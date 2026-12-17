/** Kervan Web Frontend — with tab support */

// Client modules (#739): `index.html` loads them ahead of this file, and a half-deploy
// used to throw on the first read, killing everything below. `loadModule` makes that a
// named, announced loss. If `moduleGuard.js` itself is what did not land, we are back to
// pre-#739 behaviour and a missing sibling is fatal again — no guard can guard itself.
const moduleGuard = window.KervanModuleGuard?.create({
  setStatus,
  addSystemMessage,
  esc,
  // Not `tabs.size`: `tabs` is a `const` declared 350 lines below, and a guard that
  // reads it from a timer can meet its TDZ if anything above throws first.
  isBooted: () => !!document.querySelector(".tab-messages"),
}) ?? {
  loadModule: (file, module, deps) => module?.create?.(deps),
  moduleMember: (file, module, name) => module?.[name],
};

const tabHistory = moduleGuard.loadModule(
  "tabHistory.js",
  window.KervanTabHistory,
  {
    getActiveMsgEl,
    addUserMessage,
    addSystemMessage,
    ensureAssistantMessage,
    ensureTextSegment,
    renderAssistantText,
    esc,
    toolLabel,
  },
);
const $ = (id) => document.getElementById(id);

// Submit-path busy refusal — wire SSOT: kervan-ipc's `JSONRPC_SESSION_BUSY`.
const JSONRPC_SESSION_BUSY = -32001;

// #1083 composer ceiling: JS twin of `--composer-max-height` (style.css).
// shell1083.test.ts pins the pair so the pill's grown height and the
// textarea's cap cannot drift apart.
const COMPOSER_MAX_HEIGHT_PX = 150;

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
const railStatusEl = $("rail-status");
const slashMenuEl = $("slash-menu");
// #1083 + #1090: index.html loads slashMenu.js before app.js, and
// create() attaches the menu's own "input" listener synchronously, so
// the instance is built eagerly at boot (like every other moduleGuard
// module): the listener is live before the first keystroke, and a
// half-deploy names the missing file in the transcript at boot instead
// of on the first keystroke; the stub makes every call a no-op. No
// prime is needed from here — calling onInput() per keystroke would
// only render the menu twice.
const _slashMenu = moduleGuard.loadModule(
  "slashMenu.js",
  window.KervanSlashMenu,
  { inputEl, menuEl: slashMenuEl },
);
// The rail's connection dot mirrors the same classes the sidebar status
// line carried; setStatus is the one owner, so the dot cannot drift from
// the text a screen reader announces.
function setRailStatus(cls) {
  if (!railStatusEl) return;
  railStatusEl.classList.toggle("connected", cls === "connected");
  railStatusEl.classList.toggle("error", cls === "error");
}
const sessionInfoEl = $("session-info"),
  statusTextEl = $("status-text"),
  projectListEl = $("project-list"),
  projectNewEl = $("project-new");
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
// Strict mermaid neutralizes HTML labels itself; this wrapper is the guard
// immediately before every diagram innerHTML sink.
//
// It is DOMPurify-only, and it fails closed. A string regex scrub cannot be
// complete: a script end tag carrying an attribute slips an end-tag pattern, an
// event handler split across a chunk boundary is not tag-shaped, and dropping
// one `on...=` attribute can re-form another (CodeQL js/bad-tag-filter,
// js/incomplete-multi-character-sanitization). When the sanitizer bundle is
// missing the caller keeps the diagram source text rather than render SVG
// nothing verified.
function sanitizeDiagramSvg(svg) {
  if (typeof DOMPurify === "undefined" || !DOMPurify.sanitize) return "";
  return DOMPurify.sanitize(String(svg ?? ""), {
    USE_PROFILES: { svg: true, svgFilters: true },
    ADD_ATTR: ["xmlns", "xmlns:xlink"],
  });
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
      // No sanitizer, no diagram: the code block stays visible rather than
      // injecting SVG nothing verified.
      const safe = sanitizeDiagramSvg(svg);
      if (!safe) throw new Error("diagram sanitizer unavailable");
      const wrapper = document.createElement("div");
      wrapper.className = "mermaid-block";
      wrapper.innerHTML = safe;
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
  setRailStatus(c);
}
function fmtTok(n) {
  return n >= 1000 ? (n / 1000).toFixed(1) + "k" : String(n);
}
// Tokens are untrusted: coerce to finite integers before innerHTML (#1200).
const tokenCountLabel = (n) => {
  const value = Math.floor(Number(n));
  return Number.isFinite(value) ? Math.max(0, value).toLocaleString() : "0";
};
function esc(s) {
  return String(s ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}
// Highlight on RAW text, then escape each slice separately. Escaping first and
// matching /amp/gi inside "&amp;" corrupts the entity into "&<mark>amp</mark>;"
// (#769). Literal string search also removes the regex-metacharacter hazard,
// so callers no longer need escapeRegExp for the query.
function highlightEscaped(text, query) {
  const raw = String(text ?? "");
  const needle = String(query ?? "").toLowerCase();
  if (!needle) return esc(raw);
  const hay = raw.toLowerCase();
  let out = "",
    from = 0,
    idx;
  while ((idx = hay.indexOf(needle, from)) !== -1) {
    out +=
      esc(raw.slice(from, idx)) +
      "<mark>" +
      esc(raw.slice(idx, idx + needle.length)) +
      "</mark>";
    from = idx + needle.length;
  }
  return out + esc(raw.slice(from));
}
// Regex-escape for the few remaining RegExp builds (Mermaid node tokens).
function escapeRegExp(s) {
  return String(s ?? "").replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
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
  const prevFocus = document.activeElement;
  const closeBtn = document.createElement("button");
  closeBtn.type = "button";
  closeBtn.className = "image-modal-close";
  closeBtn.setAttribute("aria-label", "Close image");
  closeBtn.textContent = "\u00D7";
  const close = () => {
    m.remove();
    document.removeEventListener("keydown", onKey, true);
    if (prevFocus && typeof prevFocus.focus === "function") prevFocus.focus();
  };
  // Capture phase: a11y.js only handles Escape for surfaces in its DISMISSABLE
  // registry, which this dynamically created modal is not part of (#769).
  const onKey = (e) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  };
  closeBtn.onclick = close;
  m.onclick = (e) => {
    if (e.target === m) close();
  };
  m.appendChild(img);
  m.appendChild(closeBtn);
  document.addEventListener("keydown", onKey, true);
  document.body.appendChild(m);
  closeBtn.focus();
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
 * Append a message row to a tab's transcript and keep it bounded. Every
 * `.msg` row goes through here, so a new renderer cannot bypass the window.
 */
function appendMessageRowFor(tab, el) {
  const container = tab?.msgEl || messagesEl;
  container.appendChild(el);
  capTranscriptFor(tab);
  refreshTabEmptyFor(tab);
}
function appendMessageRow(el) {
  appendMessageRowFor(tabs.get(activeTab), el);
}

/**
 * A parked tab (#779) has no socket, so everything in it that would need one has
 * to stop offering itself. Two silent no-ops are worse than no control at all:
 *
 *  - a turn's `aria-busy` mutes the very row that explains the park (and, before
 *    a reconnect, its outcome), and its disabled composer leaves nothing to type
 *    into after the retry succeeds;
 *  - a permission or trust card keeps its buttons enabled, and the decision they
 *    carry belongs to the socket the gateway just closed.
 *
 * The composer is NOT disabled: a parked tab can be typed into and the submit
 * says why it cannot go (see `submitPrompt`). Silently swallowing an Enter is
 * the failure this function exists to prevent.
 */
function releaseDeadTabUi(tab) {
  const s = tab?.state;
  if (s && s.queryStartTime > 0) {
    // The turn cannot stream here any more; a reconnect re-derives busy from
    // `init` (see handleTabInitMessage), so the turn state is cleared rather than
    // left as a "turn running" claim this tab can never resolve. The elapsed
    // counter restarts on reconnect — the turn's age is unrecoverable once the
    // socket is gone. `setBusy(false)` is what unmutes the live region, so the
    // park's own row is announced.
    s.queryStartTime = 0;
    if (tab === tabs.get(activeTab)) setBusy(false);
  }
  for (const el of tab?.msgEl?.querySelectorAll(
    ".trust-dialog button, .permission-dialog button",
  ) ?? []) {
    el.disabled = true;
  }
}

function persistTabs() {
  window.KervanTabs?.savePersistedTabs(
    window.localStorage,
    // A parked tab (#779) is left out: persisting it re-opens the storm on reload.
    [...tabs.entries()].filter(([, t]) => !t?.terminal),
    activeTab,
  );
}

const turnState = moduleGuard.loadModule(
  "turnState.js",
  window.KervanTurnState,
  {
    getActiveState,
    getActiveMsgEl,
    setBusy,
    addSystemMessage,
    setStatus,
    clearStreamAffordances,
    esc,
    restoreComposerText: (text) => {
      inputEl.value = mergeComposer(inputEl.value, text);
      fitComposerHeight();
      // A refusal puts the operator's text back without an `input` event;
      // the send gate must follow it, or the restored prompt sits under a
      // disabled button (#1083).
      updateSendEnabled();
    },
    streamStickThresholdPx: STREAM_STICK_THRESHOLD_PX,
    onOpenHistory: () => $("btn-history")?.click(),
  },
);
const {
  capTranscriptFor,
  retirePendingTools,
  resetTurnState,
  releaseUnstartedTurn,
  restoreParkedRefusal,
  mergeComposer,
  switchDraft,
  inheritDraft,
  clearTranscript,
} = turnState;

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
    pendingTail: null,
    tailFetchedFor: -1,
    tailQueue: [],
    sessionId: "",
    msgCount: 0,
    contextTokens: 0,
    totalCost: 0,
    loopNum: 0,
    loopToolCount: 0,
    lastStreamType: "",
    thinkingText: "",
    _thinkingEl: null,
    // #1083 prompt history: per-tab, in-memory only (no second store). An
    // accepted prompt joins on submit; the draft being edited is parked
    // separately so stepping past the newest entry restores it verbatim.
    promptHistory: [],
    promptHistoryIndex: -1,
    promptHistoryDraft: "",
  };
  const tab = { ws: null, msgEl, state, label, cwd };
  // Designed empty state (#1083): greeting + suggestions, shown only while
  // the tab has no rows. Built here so it exists from the first paint, and
  // retired by refreshTabEmpty the moment any row lands.
  const emptyEl = buildTabEmptyState(tab);
  if (emptyEl) msgEl.appendChild(emptyEl);
  tabs.set(cwd, tab);
  renderTabBar();
  persistTabs();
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
/** Fit the composer to its content; one owner, so no path leaves it stale. */
function fitComposerHeight() {
  inputEl.style.height = "auto";
  inputEl.style.height =
    Math.min(inputEl.scrollHeight, COMPOSER_MAX_HEIGHT_PX) + "px";
}

// ── Designed empty state (#1083) ──
// Static client-side suggestions: no RPC, no new store. A suggestion FILLS
// the composer (it never sends), so the operator's first prompt is still
// theirs to edit. The block is chrome, not conversation: it carries no .msg
// class, so neither the transcript cap nor the live region counts it.
const EMPTY_SUGGESTIONS = [
  "Summarize what this project does and how it is structured.",
  "Show me the current git status and recent changes.",
  "List the tools and skills available in this session.",
  "Explain the last error or failing check you can find.",
];
function fillComposer(tab, text) {
  if (!text) return;
  // Suggestions are an affordance for the empty tab; filling the shared
  // composer only makes sense while that tab is the one on screen.
  if (tab && tabs.get(activeTab) !== tab) return;
  inputEl.value = text;
  fitComposerHeight();
  updateSendEnabled();
  inputEl.focus();
}
function buildTabEmptyState(tab) {
  const wrap = document.createElement("div");
  wrap.className = "tab-empty-state";
  const heading = document.createElement("h2");
  heading.textContent = "How can I help?";
  wrap.appendChild(heading);
  const list = document.createElement("div");
  list.className = "tab-empty-suggestions";
  for (const text of EMPTY_SUGGESTIONS) {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "empty-suggestion";
    btn.textContent = text;
    btn.addEventListener("click", () => fillComposer(tab, text));
    list.appendChild(btn);
  }
  wrap.appendChild(list);
  return wrap;
}
/**
 * Show the empty state iff `tab` has no rows. The condition lives here, not
 * in the choke point: `appendMessageRowFor` stays an unconditional append
 * (the #721 suite pins that), and only the visible tab's chrome is touched.
 */
function refreshTabEmptyFor(tab) {
  if (!tab || tab !== tabs.get(activeTab) || !tab.msgEl) return;
  refreshTabEmpty(tab);
}
function refreshTabEmpty(forTab) {
  const tab = forTab || tabs.get(activeTab);
  if (!tab || !tab.msgEl) return;
  const hasRows = !!tab.msgEl.querySelector(".msg");
  const empty = tab.msgEl.querySelector(".tab-empty-state");
  if (hasRows) {
    empty?.remove();
  } else if (!empty) {
    const el = buildTabEmptyState(tab);
    if (el) tab.msgEl.appendChild(el);
  }
}

function activateTab(cwd) {
  const tab = tabs.get(cwd);
  if (!tab) return;
  // One composer for every tab: park the outgoing draft (#741 review).
  const outgoing = tabs.get(activeTab)?.state;
  // Hide all tab message containers, show the active one
  tabs.forEach((t) => {
    t.msgEl.style.display = "none";
  });
  tab.msgEl.style.display = "block";
  activeTab = cwd;
  const shown = switchDraft(outgoing, tab.state, inputEl.value);
  if (shown !== null) {
    inputEl.value = shown;
    fitComposerHeight();
  }
  const isHome =
    cwd === "__home__" ||
    cwd === "__default__" ||
    tab.state.sessionId === "home";
  // Update session info
  updateSessionInfo(tab, cwd);
  document.title =
    "Kervan - " + (isHome ? "Home HQ" : cwd.split("/").pop() || cwd);
  const live = tab.ws?.readyState === 1;
  // A parked tab (#779) will not reconnect on its own: activation brings its
  // retry control up instead of claiming "Connecting…".
  if (!RC?.armParkedRetry(tab, { onRetry: () => connectTab(cwd), cwd }))
    setStatus(live ? "Connected" : "Connecting…", live ? "connected" : "");
  RC?.reviveIfDead(tab, cwd, connectTab);
  renderTabBar();
  persistTabs();
  // Update project list active state
  projectListEl.querySelectorAll(".project-item").forEach((el) => {
    if (el.dataset.cwd === "__home__") {
      el.classList.toggle("active", isHome);
    } else {
      el.classList.toggle("active", !isHome && el.dataset.cwd === cwd);
    }
  });
  setBusy(tab.state.queryStartTime > 0);
  // #1083: a tab switch swaps the composer text (switchDraft above) — the
  // send gate and the empty state must follow the tab now on screen, and a
  // history walk never carries across tabs.
  tab.state.promptHistoryIndex = -1;
  tab.state.promptHistoryDraft = "";
  // The swap above fires no `input` event, so an open slash menu would keep
  // showing rows for the previous tab's text.
  _slashMenu?.close();
  updateSendEnabled();
  refreshTabEmpty();
  // This tab's own history (#736): write the tail parked while it was in the
  // background, or ask for one it never got. Dropped tails left it empty until reload.
  const st = tab.state;
  if (st.pendingTail) {
    // Written once; if it filled up meanwhile, the replay is dropped rather than
    // appended under newer rows - and the tab is no longer empty, which was the point.
    tabHistory.handleTabTalkTail({ data: st.pendingTail }, tab, "auto");
    st.pendingTail = null;
  } else if (st.tailFetchedFor !== st.msgCount) {
    if (tabHistory.askForTail(tab, "auto"))
      panelRpcOwners.set("talkTail", "auto");
  }
  // A refusal parked while this tab was in the background: the row belongs to it.
  if (tab.state.submitNotice) {
    addSystemMessage("\u26A0 " + esc(tab.state.submitNotice));
    tab.state.submitNotice = null;
    // The refusal was carrying this tab's unsent prompt (#741).
    restoreParkedRefusal(tab.state);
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
    // The composer's text joins the next tab's draft rather than replacing it.
    const next = [...tabs.keys()].at(-1);
    if (next) inheritDraft(tabs.get(next).state, inputEl.value);
    if (next) activateTab(next);
  }
  renderTabBar();
  persistTabs();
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
  return el;
}
function ensureAssistantMessageFor(tab) {
  const s = tab?.state || getActiveState();
  if (!s.currentAssistantEl) {
    const el = document.createElement("div");
    el.className = "msg assistant";
    el.innerHTML =
      '<div class="msg-header">Kervan</div><div class="msg-content"></div>';
    // Reference first, append second: the trim inside `appendMessageRowFor` reads
    // `currentAssistantEl` to decide what it may not remove.
    s.currentAssistantEl = el;
    s._currentTextEl = null; // current text segment being streamed into
    appendMessageRowFor(tab || tabs.get(activeTab), el);
  }
  return s.currentAssistantEl.querySelector(".msg-content");
}
function ensureAssistantMessage() {
  return ensureAssistantMessageFor(tabs.get(activeTab));
}
function ensureTextSegmentFor(tab) {
  const s = tab.state;
  const container = ensureAssistantMessageFor(tab);
  if (!s._currentTextEl || s._currentTextEl.parentNode !== container) {
    s._currentTextEl = document.createElement("div");
    s._currentTextEl.className = "msg-body";
    container.appendChild(s._currentTextEl);
  }
  return s._currentTextEl;
}
function ensureTextSegment() {
  return ensureTextSegmentFor(tabs.get(activeTab));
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
// A background tab's rAF never fires, so its buffered text must be committed
// into that tab's own transcript at a turn boundary or `resetTurnState` erases
// it (#764). Only active-tab UI (stick scrolling, global affordances) stays
// behind `isActive()` in the stream handler.
function flushStreamSegmentFor(tab) {
  const s = tab.state;
  if (s.currentText) {
    const body = ensureTextSegmentFor(tab);
    body.innerHTML = renderMarkdown(s.currentText);
    attachCodeCopyButtons(body);
    attachMediaHandlers(body);
    renderMermaidBlocks(body);
    if (window.SmartUI) window.SmartUI.render(body);
    s._streamCache = null;
  }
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

// #1164: the diff panel is loaded first and handed into toolCards as the
// `showDiffPreview` callback, so a card's own `View diff` button opens it.
// Nothing auto-opens it anymore — the tool_result handler below no longer
// sniffs for diffs (that gate moved into the card, which renders the
// summary-and-button when the result is a diff).
const { showDiffPreview, looksLikeDiff, diffSummary } = moduleGuard.loadModule(
  "diffPanel.js",
  window.KervanDiffPanel,
  { $ },
);
const toolCards = moduleGuard.loadModule(
  "toolCards.js",
  window.KervanToolCards,
  {
    getActiveTab: () => tabs.get(activeTab),
    ensureAssistantMessageFor,
    beginStick,
    endStick,
    esc,
    showImageModal,
    showDiffPreview,
    looksLikeDiff,
    diffSummary,
    $,
  },
);
const { addToolCall, addToolResult } = toolCards;

function addStatsBar(result) {
  const stick = beginStick();
  addStatsBarFor(tabs.get(activeTab), result);
  endStick(stick);
}
// Tab-scoped stats: a background tab's `result` still owns these numbers.
function addStatsBarFor(tab, result) {
  const s = tab.state;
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
      esc(fmtTok(result.usage.input_tokens)) +
      " \u2193" +
      esc(fmtTok(result.usage.output_tokens)) +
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
}

function addPermissionRequest(toolName, input, toolUseId, targetPath, tab) {
  const target = tab || tabs.get(activeTab);
  if (!target?.state) return;
  const s3 = target.state;
  const isActive = target === tabs.get(activeTab);
  const stick = isActive ? beginStick() : null;
  if (s3._currentTextEl) s3._currentTextEl = null;
  const body = ensureAssistantMessageFor(target),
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
      // Answer on the owning tab's socket: the card is only clickable once its
      // tab is on screen, but resolving by tab keeps a late click honest (#764).
      const w = target.ws;
      if (!w) return;
      if (w.readyState !== undefined && w.readyState !== 1) return;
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
        esc(b.dataset.d) +
        "</div>";
      // Re-armed from the turn state, not by assumption: the trust card arrives
      // on a fresh connection with no turn in flight, where an unconditional
      // mute would leave the log busy with no terminal event to release it.
      if (target === tabs.get(activeTab))
        window.KervanA11y?.setBusy(s3.queryStartTime > 0);
    };
  });
  // Unmuted before the card lands: an aria-busy ancestor defers its alert, and
  // nothing streams while this question is open. A background tab must not
  // unmute the tab currently on screen.
  if (isActive) window.KervanA11y?.setBusy(false);
  body.appendChild(div);
  if (stick) endStick(stick);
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

function addTrustCard(data, tab) {
  const target = tab || tabs.get(activeTab);
  if (!target?.state) return;
  const s3 = target.state;
  const isActive = target === tabs.get(activeTab);
  const stick = isActive ? beginStick() : null;
  if (s3._currentTextEl) s3._currentTextEl = null;
  const body = ensureAssistantMessageFor(target),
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
      const w = target.ws;
      if (!w) return;
      if (w.readyState !== undefined && w.readyState !== 1) return;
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
      if (target === tabs.get(activeTab))
        window.KervanA11y?.setBusy(s3.queryStartTime > 0);
    };
  });
  // Unmuted before the card lands: an aria-busy ancestor defers its alert, and
  // nothing streams while this question is open.
  if (isActive) window.KervanA11y?.setBusy(false);
  body.appendChild(div);
  if (stick) endStick(stick);
}

function handleTrustGranted(data, tab) {
  addSystemMessageFor(
    "\u{1F6E1}\uFE0F Workspace trusted (" +
      esc(String(data?.scope || "")) +
      "). Reloading\u2026",
    tab,
  );
  setTimeout(() => location.reload(), 900);
}

function showTrustDenied(data, tab) {
  addSystemMessageFor(
    "\u26D4\uFE0F Workspace trust denied \u2014 this tab stays closed to the agent. " +
      "Grant from the host later with <code>kervan trust add &lt;path&gt;</code>.",
    tab,
  );
}

// A failed grant is a VISIBLE outcome, not a silent reconnect loop (#435):
// render the reason plus the host-side remediation in the transcript.
function showTrustError(data, tab) {
  const remediation = String(data?.remediation || "");
  addSystemMessageFor(
    "\u26A0\uFE0F " +
      esc(String(data?.message || "Workspace trust grant failed")) +
      (remediation
        ? '<div style="color:var(--text-dim);margin-top:4px">' +
          esc(remediation) +
          "</div>"
        : ""),
    tab,
  );
}

function addSystemMessageFor(html, tab) {
  const target = tab || tabs.get(activeTab);
  const stick = target === tabs.get(activeTab) ? beginStick() : null;
  const el = document.createElement("div");
  el.className = "msg assistant";
  el.innerHTML =
    '<div class="msg-header">System</div><div class="msg-body">' +
    html +
    "</div>";
  appendMessageRowFor(target, el);
  if (stick) endStick(stick);
  // #782: the park's Retry control needs the row it explains, so the caller can
  // put a reachable button in the transcript when the sidebar is off-canvas.
  return el;
}
function addSystemMessage(html) {
  addSystemMessageFor(html, tabs.get(activeTab));
}
// Projects & WebSocket per tab
function loadProjects(ws = getActiveWs()) {
  if (ws?.readyState === 1)
    ws.send(JSON.stringify({ action: "rpc", method: "projectsList" }));
}

// Projects sidebar moved to projectsPanel.js (#788): the row list is where an
// entry the daemon cannot open appears, so it owns the rule that such a row is
// not offered as a tab.
const projectsTrust = moduleGuard.loadModule(
  "projectsTrust.js",
  window.KervanProjectsTrust,
  {},
);
const projectsPanel = moduleGuard.loadModule(
  "projectsPanel.js",
  window.KervanProjectsPanel,
  {
    listEl: projectListEl,
    newWorkspaceEl: projectNewEl,
    submitPrompt,
    confirmAction: (message) => window.confirm(message),
    esc,
    trust: projectsTrust,
    getActiveTab: () => activeTab,
    getTab: (cwd) => tabs.get(cwd),
    openHome,
    openProject,
  },
);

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

// Diff preview lives in diffPanel.js (#1160; toolCards.js before that, #726).

/**
 * Resolve the placeholder `__default__` / `__home__` tab key once `init` names
 * the real session (#764). `activeTab` is only followed when it still points at
 * the tab being renamed, and a key that already belongs to another tab wins —
 * overwriting it would leak that tab's socket and transcript DOM node. Returns
 * false when the placeholder was displaced so the caller stops handling `init`.
 */
function rekeyTab(from, to, tab) {
  if (from === to) return true;
  const wasActive = activeTab === from;
  const existing = tabs.get(to);
  if (existing && existing !== tab) {
    const staleWs = tab.ws;
    tab.ws = null;
    try {
      staleWs?.close();
    } catch {}
    tab.msgEl?.remove();
    tabs.delete(from); // drop the displaced placeholder entirely
    if (wasActive) activateTab(to);
    return false;
  }
  tabs.delete(from);
  tab.cwd = to;
  tabs.set(to, tab);
  if (wasActive) activeTab = to;
  return true;
}

function connectTab(cwd) {
  const tab = tabs.get(cwd);
  if (!tab) return;
  if (tab.ws) {
    try {
      tab.ws.close();
    } catch {}
    tab.ws = null;
  }
  // Opening a socket un-parks: a stale flag would drop a live tab from storage.
  tab.terminal = false;
  if (typeof tab.reconnectAttempts !== "number") tab.reconnectAttempts = 0;
  // Null it, not just clear it: `activateTab` treats a pending timer as "a
  // retry is already scheduled" and a stale handle would read as pending
  // forever after the budget was spent.
  clearTimeout(tab.reconnectTimer);
  tab.reconnectTimer = null;

  const isDefault = cwd === "__default__";
  const isHome = cwd === "__home__";
  window.KervanEntryAuth?.stripTokenFromAddressBar();

  const wsParams = new URLSearchParams();
  if (isHome) {
    wsParams.set("session", "home");
  } else if (!isDefault) {
    wsParams.set("cwd", cwd);
  }
  const qs = wsParams.toString();
  const wsUrl =
    (location.protocol === "https:" ? "wss:" : "ws:") +
    "//" +
    location.host +
    "/" +
    (qs ? "?" + qs : "");
  // Repaint before the handshake: releasing a retry control restores the line it
  // found at arm time, and that text can be a stale "Connected" from before the
  // park. Without this the operator sees green over a socket that is still
  // handshaking (#779 review).
  if (tabs.get(activeTab) === tab) setStatus("Connecting\u2026", "");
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
    // Named: a parked tab's retry control must survive ANOTHER tab connecting.
    window.dispatchEvent(
      new CustomEvent("kervan:connected", { detail: { cwd } }),
    );
    // Identity, not key: `rekeyTab` renames `__default__`/`__home__` to the real
    // session id, so comparing keys left this closure repainting "Connected" for
    // whatever tab was active — including over a parked tab's retry control,
    // which is a live button that then spends a refused upgrade (#779 review).
    if (tabs.get(activeTab) === tab) setStatus("Connected", "connected");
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
      const realCwd = msg.cwd || cwd;
      const kept = isHomeSession
        ? rekeyTab(cwd, "__home__", tab)
        : rekeyTab(cwd, realCwd, tab);
      if (!kept) {
        renderTabBar();
        persistTabs();
        return;
      }
      tab.label = isHomeSession
        ? "🏠 Home HQ"
        : realCwd.split("/").pop() || realCwd;
      renderTabBar();
      // `savePersistedTabs` skips `__default__`: without this the first
      // session of a fresh page is never written to localStorage (#764).
      persistTabs();
    }
    const rpcErr = window.KervanRpcErrorGuard?.rpcResultError(msg);
    if (rpcErr) {
      tabHistory.forgetTailRequest(tab, msg);
      showRpcError(rpcErr, msg.method, tab.cwd === activeTab);
      return;
    }
    handleTabMessage(tab, msg);
  };
  w.onclose = async (evt) => {
    if (tab.ws !== w) return;
    tab.reconnectTimer = null;
    // Classification, the auth probe and the retry plan live in reconnect.js:
    // a terminal code parks the tab instead of retrying what retrying cannot fix.
    const plan = await RC?.handleClose(tab, evt, {
      isActive: activeTab === tab.cwd,
      cwd: tab.cwd,
      setStatus,
      onRetry: () => connectTab(tab.cwd),
      addSystemMessage: (text) => addSystemMessageFor(esc(text), tab),
      // A parked workspace must not come back through the tab store on reload,
      // and every control in that tab that needs a socket must stop offering
      // itself: a button that can only no-op is a lie.
      onParked: () => {
        persistTabs();
        releaseDeadTabUi(tab);
      },
      stillCurrent: () => tab.ws === w,
    });
    if (plan)
      tab.reconnectTimer = setTimeout(() => connectTab(tab.cwd), plan.delayMs);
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
      if (idx >= 0) {
        let role = "Kervan";
        if (el.classList.contains("user")) role = "You";
        // System rows are `.msg.assistant` too — the header is the only
        // distinction, and labelling them "Kervan" misattributes them (#769).
        else if (el.querySelector(".msg-header")?.textContent === "System")
          role = "System";
        hits.push({
          el,
          role,
          snippet: t.slice(Math.max(0, idx - 30), idx + q.length + 50),
          query: q,
        });
      }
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
                highlightEscaped(h.snippet, h.query) +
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
// Image & Document attachments (extracted to attachments.js, #726)
// ═══════════════════════════════════════════════════════════════
const attachmentsUi = moduleGuard.loadModule(
  "attachments.js",
  window.KervanAttachments,
  {
    uploadBtn,
    imageInput,
    imagePreviewEl,
    docUploadBtn,
    docInput,
    docPreviewEl,
    // Rendered previews are the one place staged files leave the queue
    // without an input event (the ✕ on a thumbnail/document chip). Keep
    // the send gate in lockstep there, or deleting the last staged file
    // leaves an enabled send button over an empty composer (#1083).
    onPendingChange: () => updateSendEnabled(),
  },
);
const { buildAttachments, clearPendingImages, clearPendingDocuments } =
  attachmentsUi;
// #1083: staged-file presence, read defensively — `setBusy` can run before
// this const exists on a half-deploy, and a throw there would strand the
// composer. A missing module stages nothing, which is the honest answer.
function hasStagedAttachments() {
  try {
    return (
      (typeof attachmentsUi.getPendingImages === "function" &&
        attachmentsUi.getPendingImages().length > 0) ||
      (typeof attachmentsUi.getPendingDocuments === "function" &&
        attachmentsUi.getPendingDocuments().length > 0)
    );
  } catch (_) {
    return false;
  }
}
// Send-button state (#1083): disabled+dimmed iff the composer is empty and
// nothing is staged. Busy is orthogonal — `setBusy` hides send and shows
// abort; this only ever touches the affordance of the visible button.
function updateSendEnabled() {
  if (!btnSend) return;
  const enabled = !!inputEl.value.trim() || hasStagedAttachments();
  btnSend.disabled = !enabled;
  btnSend.setAttribute("aria-disabled", String(!enabled));
}
const formatFileSize = moduleGuard.moduleMember(
  "attachments.js",
  window.KervanAttachments,
  "formatFileSize",
);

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
  if (!b) {
    updateSendEnabled();
    inputEl.focus();
  }
}

// SmartUI actionable buttons submit their own prompt. They must never write
// into the shared composer: that would overwrite an unsent draft, and when a
// turn is busy the early return would strand the SmartUI prompt there (#767).
window.addEventListener("smartui:send", (e) => {
  try {
    submitPrompt(String(e.detail ?? ""), null);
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

/**
 * Submit a prompt from either surface. The text and attachments are explicit
 * arguments so SmartUI actions can submit without touching the shared composer
 * or the pending file list (#767). Returns false when the turn was not accepted.
 */
function submitPrompt(t, attachments) {
  if (!t.trim() && !attachments) return false;
  const w = getActiveWs();
  if (!w || w.readyState !== 1) {
    // A submit that cannot go must not vanish: the row and the status line are
    // the only feedback surfaces a dead socket leaves (#779). Two states, told
    // apart because the remedy differs — parked means only the operator can open
    // it again; CONNECTING means the Retry click is already in flight.
    //
    // A local-only slash command (`/clear`, `/history`, …) needs no socket, so it
    // is not explained away here; it stays exactly as silent as before.
    if (!t.startsWith("/")) {
      if (tabs.get(activeTab)?.terminal) {
        addSystemMessage(
          "\u26D4 This tab is not connected \u2014 press Retry in the sidebar to reconnect.",
        );
        setStatus("Not connected \u2014 press Retry", "error");
      } else if (w && w.readyState === 0) {
        addSystemMessage(
          "\u231B Still connecting \u2014 try again in a moment.",
        );
        setStatus("Connecting\u2026", "");
      }
    }
    return false;
  }
  // Handle slash commands (only if no attachments)
  if (t.startsWith("/") && !attachments) {
    if (t === "/compact") {
      w.send(JSON.stringify({ action: "compact" }));
      addSystemMessage("\u{1F5DC}\uFE0F Compacting...");
      return true;
    }
    if (t === "/history") {
      tabHistory.requestTail(tabs.get(activeTab), "explicit", 100);
      panelRpcOwners.set("talkTail", "explicit");
      return true;
    }
    if (t === "/clear") {
      clearTranscript();
      refreshTabEmpty();
      return true;
    }
    if (t === "/abort") {
      doAbort();
      return true;
    }
    if (t === "/health" || t === "/health all") {
      panelBody.dataset.healthAll = t === "/health all" ? "1" : "";
      openPanel(
        "🏥 Tool Health",
        '<div id="panel-health-info" class="panel-empty">Loading...</div>',
      );
      panelRpc("toolHealth");
      return true;
    }
    // Unknown command — send as regular message
  }
  const s = getActiveState();
  // One turn at a time from this tab. `setBusy` disables the composer for it, but
  // a `smartui` action button calls this directly — and a second submit would
  // append a user row the daemon then refuses (the `JSONRPC_SESSION_BUSY`
  // refusal), reset the
  // live turn's stream state, and leave the answer streaming into a second bubble
  // under a prompt that was never sent.
  if (s.queryStartTime > 0) {
    // Both surfaces, because they cover different readers: the row is where a
    // sighted operator looks (the status line lives in the sidebar, a closed drawer
    // on a phone — closed by this very click on wide layouts), and the status line
    // is the `role=status` live region a screen reader announces.
    addSystemMessage("\u26A0 A turn is running \u2014 abort it before sending");
    setStatus("A turn is running \u2014 abort it before sending", "error");
    return false;
  }
  s._pendingUserEl = addUserMessage(
    t,
    attachments
      ? attachmentsUi.getPendingImages().map((i) => i.dataUrl)
      : undefined,
    attachments
      ? attachmentsUi
          .getPendingDocuments()
          .map((d) => d.file.name + " (" + formatFileSize(d.file.size) + ")")
      : undefined,
  );
  // #1083: an accepted prompt joins this tab's history here — beside the
  // optimistic row, after every refusal above has returned false. A refused
  // submit therefore never duplicates its text into history (#741 parity).
  // Trimmed, and never twice in a row: the SmartUI send path passes its
  // detail untrimmed, and resubmitting the same prompt should not make ↑
  // step through a list of identical entries.
  const entry = (t || "").trim();
  if (entry && entry !== s.promptHistory.at(-1)) {
    if (!Array.isArray(s.promptHistory)) s.promptHistory = [];
    s.promptHistory.push(entry);
    if (s.promptHistory.length > 100) s.promptHistory.shift();
    s.promptHistoryIndex = -1;
    s.promptHistoryDraft = "";
  }
  s.currentText = "";
  s.submitText = t || "";
  s.attachmentsRefused = !!attachments;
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
  return true;
}

function sendMessage() {
  const t = inputEl.value.trim();
  const attachments = buildAttachments();
  if (!t && !attachments) return; // need text or images
  // Clear the composer only after the turn is accepted. A refused turn must
  // leave the operator's text (and staged files) exactly where they were.
  if (!submitPrompt(t, attachments)) return;
  inputEl.value = "";
  inputEl.style.height = "auto";
  clearPendingImages();
  clearPendingDocuments();
  // #1083: history was already recorded on acceptance (submitPrompt); the
  // walk state resets here so the next ↑ starts from the newest entry.
  const s = getActiveState();
  if (s) {
    s.promptHistoryIndex = -1;
    s.promptHistoryDraft = "";
  }
  updateSendEnabled();
}

// ── Composer line (#1083) ──
// IME-safe Enter: an IME-confirmed Enter must not send a half-composed
// prompt. One guard vocabulary for the page (a11y.js uses the same pair for
// Escape): `isComposing || keyCode === 229`.
function isImeComposing(e) {
  return !!(e && (e.isComposing || e.keyCode === 229));
}
// Prompt history: ↑/↓ recalls this tab's accepted prompts, most recent
// last, engaging only at the text boundaries so caret movement inside a
// multi-line draft is never hijacked. The in-progress draft is parked on
// entry and restored verbatim when stepping past the newest entry. No
// library is justified for per-tab array navigation — this stays a few
// lines behind the composer seam (see the issue's ready-made rule).
// "At the boundary" means on the first/last LINE, not at offset 0/end:
// a one-line draft's caret sits at the end after typing, and ↑ must still
// recall history from there. Inside a multi-line draft the caret stays
// free to move between lines.
function caretAtBoundary(up) {
  try {
    const value = inputEl.value || "";
    const pos = inputEl.selectionStart ?? value.length;
    if (up) return !value.slice(0, pos).includes("\n");
    return !value.slice(pos).includes("\n");
  } catch (_) {
    return (inputEl.value || "").length === 0;
  }
}
function walkPromptHistory(up) {
  const s = getActiveState();
  const hist = s && Array.isArray(s.promptHistory) ? s.promptHistory : [];
  if (!hist.length) return false;
  if (s.promptHistoryIndex < 0) {
    // Entering the walk: park what the operator is editing now.
    s.promptHistoryDraft = inputEl.value;
    s.promptHistoryIndex = hist.length - 1;
  } else if (up) {
    if (s.promptHistoryIndex > 0) s.promptHistoryIndex -= 1;
    else return true; // already at the oldest entry: swallow, stay put
  } else {
    if (s.promptHistoryIndex < hist.length - 1) {
      s.promptHistoryIndex += 1;
    } else {
      // Stepping past the newest entry restores the parked draft.
      s.promptHistoryIndex = -1;
      inputEl.value = s.promptHistoryDraft || "";
      s.promptHistoryDraft = "";
      fitComposerHeight();
      updateSendEnabled();
      return true;
    }
  }
  inputEl.value = hist[s.promptHistoryIndex] || "";
  fitComposerHeight();
  updateSendEnabled();
  return true;
}
inputEl.addEventListener("keydown", (e) => {
  if (isImeComposing(e)) return;
  // History engages only at the text boundaries; inside a multi-line draft
  // ↑/↓ keeps its native caret meaning.
  if (e.key === "ArrowUp" && caretAtBoundary(true)) {
    if (walkPromptHistory(true)) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
  }
  if (e.key === "ArrowDown" && caretAtBoundary(false)) {
    const s = getActiveState();
    if (s && s.promptHistoryIndex >= 0 && walkPromptHistory(false)) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
  }
  if (e.key === "Enter" && !e.shiftKey) {
    e.preventDefault();
    sendMessage();
  }
});
inputEl.addEventListener("input", () => {
  fitComposerHeight();
  updateSendEnabled();
  // Any edit leaves the walk: the parked draft is stale the moment the
  // operator types over a recalled entry.
  const s = getActiveState();
  if (s) {
    s.promptHistoryIndex = -1;
    s.promptHistoryDraft = "";
  }
});
// Paste & drop (#1083): stage files through the existing attachments
// pipeline — same gates, same previews, same submit shape. The capture
// layer is a thin adapter; no upload state machine is adopted (see
// slashMenu.js header / the issue survey for the rejected candidates).
const inputAreaEl = $("input-area");
function stageDroppedFiles(fileList) {
  if (!fileList || !fileList.length) return;
  try {
    attachmentsUi.addFiles(fileList);
  } catch (_) {
    /* a dead module names itself via the guard; staging stays silent */
  }
  updateSendEnabled();
}
// Clipboard capture belongs to the composer surface only. A document-wide
// paste listener would stage a copied image while the operator is typing in
// search, a panel, or any other field — silently changing the next prompt.
inputEl.addEventListener("paste", (e) => {
  const files = e.clipboardData?.files;
  if (files && files.length) stageDroppedFiles(files);
});
inputAreaEl?.addEventListener("dragover", (e) => {
  if (e.dataTransfer?.types?.includes("Files")) {
    e.preventDefault();
    inputAreaEl.classList.add("drag-over");
  }
});
inputAreaEl?.addEventListener("dragleave", () => {
  inputAreaEl.classList.remove("drag-over");
});
inputAreaEl?.addEventListener("drop", (e) => {
  inputAreaEl.classList.remove("drag-over");
  const files = e.dataTransfer?.files;
  if (!files || !files.length) return;
  e.preventDefault();
  stageDroppedFiles(files);
});
// The rail is hidden on narrow screens; the sidebar's fallback section
// carries the same destinations there. Delegating to the rail buttons
// keeps one wiring owner (the id-based panel modules) and no duplicate
// handlers to drift.
document
  .querySelectorAll("[data-rail-target]")
  .forEach((btn) =>
    btn.addEventListener("click", () =>
      document.getElementById(btn.dataset.railTarget)?.click(),
    ),
  );
btnSend.onclick = sendMessage;

// resetTurnState, retirePendingTools, clearTranscript moved to turnState.js (#726).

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
  // One place owns "this turn is over": the abort path and the terminal-frame
  // path must not disagree about which fields a dead turn leaves behind.
  resetTurnState(s);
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
$("btn-clear").onclick = () => {
  clearTranscript();
  refreshTabEmpty();
};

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
        // A tool call ends the current `.msg-body` and the next loop starts a
        // new one: `querySelector` silently dropped every post-tool segment.
        const bodies = [...el.querySelectorAll(".msg-body")]
          .map((b) => b.textContent || "")
          .filter(Boolean)
          .join("\n\n");
        const isSystem =
          el.querySelector(".msg-header")?.textContent === "System";
        md +=
          "## " + (isSystem ? "System" : "Kervan") + "\n\n" + bodies + "\n\n";
      }
    });
  const a = document.createElement("a");
  const url = URL.createObjectURL(new Blob([md], { type: "text/markdown" }));
  a.href = url;
  a.download = "kervan-" + new Date().toISOString().slice(0, 10) + ".md";
  a.click();
  URL.revokeObjectURL(url);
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
// Startup — restore persisted tabs (#723) or open initial tab
// ═══════════════════════════════════════════════════════════════
(function init() {
  const saved = window.KervanTabs?.loadPersistedTabs(window.localStorage, 5);
  if (saved && saved.tabs.length) {
    for (const entry of saved.tabs) {
      createTab(entry.cwd, entry.label);
      try {
        connectTab(entry.cwd);
      } catch {
        // A single failed tab connection must not block restoring the rest.
      }
    }
    activateTab(saved.active);
    return;
  }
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

function handleTabInitMessage(tab, msg, cwd, s, isActive) {
  // A new socket voids the requests the old one carried (#736): no orphan purposes.
  s.tailQueue.length = 0;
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
  // Outside the branch, before it zeroes the value: inside, the busy path threw (#734).
  const wasRunning = s.queryStartTime;
  if (reconcile.reset) {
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
    // #662: only an empty transcript is restored from the tail (fresh page load /
    // Clear); a populated tab reconnecting mid-conversation must not refetch.
    if (tabHistory.askForTail(tab, "auto") && tab.cwd === activeTab)
      panelRpcOwners.set("talkTail", "auto");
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
      else flushStreamSegmentFor(tab); // commit this tab's pre-tool text (#764)
      s.toolCount++;
      s.currentText = "";
      // I1: the reset must invalidate the settle cache too. In a
      // background tab the tab-scoped flush clears it above; either way a
      // surviving cache would keep settledIdx pointing into the pre-tool
      // text and the post-switch catch-up render would drop the new head.
      s._streamCache = null;
      // Detect new loop: if last event was tool_result (or first tool), it's a new loop
      if (s.lastStreamType !== "tool_use") {
        s.loopNum++;
        s.loopToolCount = 0;
        const container = ensureAssistantMessageFor(tab);
        const hdr = document.createElement("div");
        hdr.className = "loop-header";
        hdr.textContent = "\u{1F504} loop " + s.loopNum;
        container.appendChild(hdr);
      }
      s.loopToolCount++;
      s.lastStreamType = "tool_use";
      s._pendingUserEl = null;
      addToolCall(e.tool_name, e.input, e.tool_use_id, tab);
      break;
    case "tool_result": {
      s.lastStreamType = "tool_result";
      // #1164: no diff sniff and no auto-open here anymore. If the result is
      // a diff, the card itself renders the `+N −M · K files · K hunks`
      // summary and its `View diff` button; only its click opens the panel.
      addToolResult(e.tool_use_id, e.output, e.is_error, tab);
      break;
    }
    case "permission_request":
      // The gate parks the turn until a button is clicked: a background tab
      // needs its own dialog or it freezes on an approval that never renders.
      addPermissionRequest(
        e.tool_name,
        e.input,
        e.tool_use_id,
        e.target_path,
        tab,
      );
      break;
    case "result":
      if (e.total_cost_usd !== undefined) s.totalCost = e.total_cost_usd;
      if (isActive()) {
        // Guarantee: pending frame flushed, full final render exactly once.
        flushStreamSegment();
        addStatsBar(e);
        updateSessionInfo(tab, cwd);
      } else {
        // #764: no rAF in a background tab, so commit text + stats to its own
        // transcript before resetTurnState wipes the stream state.
        flushStreamSegmentFor(tab);
        addStatsBarFor(tab, e);
      }
      if (tab.ws?.readyState === 1)
        tab.ws.send(
          JSON.stringify({ action: "rpc", method: "session.tokens" }),
        );
      // A turn that finished should have no pending call left; if it does, the
      // result never arrived and its card must not keep saying "Running…".
      resetTurnState(s, "No result reported");
      capTranscriptFor(tab);
      if (isActive()) setBusy(false);
      break;
    case "error": {
      // Retired before the error row is appended: that append trims, and a card
      // whose call errored out must not keep reading "Running…".
      retirePendingTools(s, "Errored");
      if (isActive()) flushStreamSegment();
      else flushStreamSegmentFor(tab);
      const errRow = document.createElement("div");
      errRow.style.color = "var(--red)";
      errRow.textContent =
        "\u2717 [" + String(e.code || "Error") + "] " + String(e.message || "");
      ensureAssistantMessageFor(tab).appendChild(errRow);
      // The scheduler is global: only the active tab's frame may cancel its rAF.
      if (isActive()) cancelStreamRender();
      resetTurnState(s);
      if (isActive()) setBusy(false);
      break;
    }
    case "state_update": {
      const p = e.patch || e;
      if (p.total_cost_usd !== undefined) s.totalCost = p.total_cost_usd;
      if (isActive()) updateSessionInfo(tab, cwd);
      break;
    }
    case "model_fallback": {
      const fbRow = document.createElement("div");
      fbRow.style.color = "var(--yellow)";
      fbRow.textContent =
        "\u26A0 " +
        String(e.from_model ?? "") +
        " \u2192 " +
        String(e.to_model ?? "");
      ensureAssistantMessageFor(tab).appendChild(fbRow);
      break;
    }
  }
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
    const role = r.role === "user" ? "You" : "Kervan";
    bh += `<div class="search-hit"><div class="hit-role">${esc(ts)} ${esc(role)}</div><div class="hit-text">${highlightEscaped(r.snippet || r.text || "", msg.data.query || "")}</div></div>`;
  }
  searchResults.innerHTML = existing + bh;
  searchOverlay.classList.remove("hidden");
}

function handleTabRpcResult(tab, msg, cwd, s, isActive) {
  if (msg.method === "session.tokens" && isActive()) {
    s.contextTokens = msg.data.current_tokens || 0;
    updateSessionInfo(tab, cwd);
  } else if (msg.method === "projectsList" && isActive()) {
    if (Array.isArray(msg.data?.projects)) {
      // #946: render() clears the sidebar before dereferencing each row, so a
      // `[null]` payload wiped it and then threw. Drop malformed rows first.
      const projects = msg.data.projects.filter(
        (p) =>
          p !== null &&
          typeof p === "object" &&
          typeof p.id === "string" &&
          typeof p.cwd === "string",
      );
      projectsPanel.render(projects);
    } else {
      console.warn(
        "[projectsList] malformed payload; keeping sidebar",
        msg.data,
      );
    }
  } else if (msg.method === "talkTail") {
    // #662: every reply consumes its own request, so no stale purpose survives.
    const purpose = s.tailQueue.shift() ?? "explicit";
    // #765: a panel ask whose panel closed before the reply arrived has no
    // surface to draw into — never turn it into an inline transcript block.
    if (purpose === "panel") return;
    if (isActive()) {
      // `tailFetchedFor` records history this tab HAS, not what it asked for: a
      // duplicate it drops, or an empty tail it cannot draw, must not retire the ask.
      const action = tabHistory.handleTabTalkTail(msg, tab, purpose);
      if (action === "replay" || action === "inline")
        s.tailFetchedFor = s.msgCount;
    } else if (purpose === "auto") {
      // Renderers write through the ACTIVE transcript, so a background tab's replay
      // has nowhere to land: park it for `activateTab` (#736) instead of dropping it.
      s.pendingTail = msg.data;
      s.tailFetchedFor = s.msgCount;
    }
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
          `\u{1F5DC}\uFE0F Compacted: ${esc(tokenCountLabel(r.tokens_before))} \u2192 ${esc(tokenCountLabel(r.tokens_after))} tokens`,
        );
      }
      break;
    case "rpcResult":
      handleTabRpcResult(tab, msg, cwd, s, isActive);
      break;
    // Trust gates park the connection until answered: a background tab must
    // render its own card/outcome or it waits on a button nobody can see (#764).
    case "trustCard":
      addTrustCard(msg.data, tab);
      break;
    case "trustGranted":
      handleTrustGranted(msg.data, tab);
      break;
    case "trustDenied":
      showTrustDenied(msg.data, tab);
      break;
    case "trustError":
      showTrustError(msg.data, tab);
      break;
    case "error":
      if (
        (msg.action === "submit" || msg.code === JSONRPC_SESSION_BUSY) &&
        s.queryStartTime > 0 &&
        !s.isStreaming
      ) {
        releaseUnstartedTurn(
          s,
          isActive(),
          msg.message,
          msg.code === JSONRPC_SESSION_BUSY,
        );
      } else if (isActive()) {
        setStatus(msg.message, "error");
      }
      break;
    case "submitRejected":
      releaseUnstartedTurn(s, isActive(), msg.message, msg.busy === true);
      break;
    case "submitDone":
      // #883: a project or trust mutation is a slash command, and the `result`
      // frame that precedes this one has already reset `queryStartTime`, so the
      // guard below never sees it. Reload the list the sidebar is built from —
      // over THIS tab's socket (the one that ran the mutation), and guarded so
      // a send race can never skip the turn-state settlement below.
      if (
        msg.data?.success !== false &&
        /^\/(projects?\s+(new|desc|prune|remove|rm)\b|trust\s+(?:add|revoke)\b)/.test(
          s.submitText || "",
        )
      )
        try {
          loadProjects(tab.ws);
        } catch (e) {
          console.warn("sidebar refresh skipped:", e);
        }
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
  // On `window` (panels.js): a bare name resolved only by global leakage.
  if (action === "mcp-refresh") {
    window.panelMcpRefresh?.(parseInt(id, 10));
  } else if (action === "task-stop") {
    window.panelTaskStop?.(id);
  }
});

function openPanel(title, contentHtml) {
  panelTitle.textContent = title;
  panelBody.innerHTML = contentHtml;
  panelOverlay.classList.remove("hidden");
}
// Which UI initiated a method, so a background failure cannot overwrite an
// unrelated open modal. Graph RPCs pass "graph"; everything else is panel-owned.
const panelRpcOwners = new Map();
function panelRpc(method, params, owner) {
  const w = getActiveWs();
  // params===undefined gönderilirse unit-variant RPC'ler (config.model gibi)
  // daemon tarafında doğru deserialize edilir; boş {} zorlamak hataya yol açar.
  const payload = { action: "rpc", method };
  if (params !== undefined) payload.params = params;
  panelRpcOwners.set(method, owner || "panel");
  if (w?.readyState === 1) {
    w.send(JSON.stringify(payload));
    return;
  }
  // Every panel paints "Loading…" when it opens, so a dropped frame here is a
  // spinner that never resolves. A parked tab (#779) never will: say so instead
  // of leaving a panel that looks like it is still working.
  if (tabs.get(activeTab)?.terminal) {
    setStatus("Not connected \u2014 press Retry", "error");
    const hint = "\u26D4 " + esc(method) + " needs a connection";
    addSystemMessage(hint + " \u2014 press Retry in the sidebar to reconnect.");
  }
}
function requestPanelTail(count) {
  panelRpcOwners.set("talkTail", "panel");
  return tabHistory.requestTail(tabs.get(activeTab), "panel", count);
}

// Visible feedback for rejected RPCs. The error text is untrusted (echoed
// from the daemon / client), so both the banner and the in-panel notice are
// built with textContent only — never innerHTML.
function showRpcError(message, method, isActiveTab = true) {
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
  // Replace the transient "Adding..."/"Deleting..." placeholder only for an
  // RPC this panel actually initiated on the active tab. A failed background
  // `session.tokens`, another tab's RPC, or graph `catalogWhy` must not wipe
  // an unrelated open dialog (#766).
  if (
    isActiveTab &&
    method &&
    panelRpcOwners.get(method) === "panel" &&
    panelOverlay &&
    !panelOverlay.classList.contains("hidden") &&
    panelBody
  ) {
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
          esc(fmtTok(data.primary_context_window)) +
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

// Memory, Cron, MCP, Background Tasks & History panels moved to panels.js (#726).
const panels = moduleGuard.loadModule("panels.js", window.KervanPanels, {
  $,
  panelOverlay,
  panelBody,
  openPanel,
  panelRpc,
  panelTail: requestPanelTail,
  esc,
});
const {
  renderMemoryPanel,
  renderCronPanel,
  renderMcpPanel,
  requestMcpRefresh,
  renderTasksPanel,
} = panels;

function renderHealthPanel(data) {
  const el = $("panel-health-info");
  if (!el) return;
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
        esc(sum.tracked) +
        "</b> tracked tool" +
        (sum.tracked === 1 ? "" : "s") +
        " healthy (" +
        esc(sum.total_calls) +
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
          esc(t.consecutive_failures) +
          " consecutive failures · " +
          esc(rate) +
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
        esc(sum.healthy || 0) +
        "/" +
        esc(sum.tracked) +
        " healthy · " +
        esc(sum.total_calls) +
        " calls total</div>",
    );
  }
  if (verbose) {
    html.push(
      '<div style="margin-top:8px;color:var(--text-dim);font-size:11px">thresholds: degrade ' +
        esc(th.degrade) +
        " / disable " +
        esc(th.disable) +
        " / recover " +
        esc(th.recovery_minutes) +
        "m</div>",
    );
    for (const t of tools) {
      if (t.status !== "Healthy") continue;
      html.push(
        '<div style="font-size:12px">• ' +
          esc(t.tool_name) +
          " — " +
          esc(t.total_calls) +
          " calls · " +
          esc(t.failure_count) +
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
  // A late reply from a background tab must never redraw the active tab's
  // panel. Its own tab-local state still goes through the original handler.
  if (tab.cwd !== activeTab) {
    _origHandleTabMessage(tab, msg);
    return;
  }
  // Intercept rpcResult for panel updates when panel is open
  if (msg.type === "rpcResult" && !panelOverlay.classList.contains("hidden")) {
    const method = msg.method,
      data = msg.data || {};
    if (method === "switchModel") {
      const el = $("panel-model-result");
      if (el) {
        el.innerHTML =
          '<div style="color:var(--green)">✓ Switched to: ' +
          esc(data.model || data.active_model || "done") +
          "</div>";
        const s = getActiveState();
        s._currentModel = data.model || data.active_model || "";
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
      if (st)
        st.textContent = "Refresh requested — waiting for states to settle…";
    } else if (
      method === "talkTail" &&
      panelTitle.textContent.includes("History")
    ) {
      const ms = data.messages || [];
      let h =
        '<div style="margin-bottom:8px;color:var(--text-dim)">Showing ' +
        esc(data.count || ms.length) +
        " of " +
        esc(data.total || "?") +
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
        esc(data.count || 50) +
        '" style="width:60px;display:inline-block"> <button id="panel-hist-load">Load</button></div>';
      panelBody.innerHTML = h;
      const loadBtn = $("panel-hist-load");
      if (loadBtn)
        loadBtn.onclick = () => {
          const c = parseInt($("panel-hist-count").value) || 50;
          requestPanelTail(c);
          panelBody.innerHTML = '<div class="panel-empty">Loading...</div>';
        };
    }
  }
  // Skip original handler for talkTail when history panel is open (avoid double-render)
  if (
    msg.type === "rpcResult" &&
    msg.method === "talkTail" &&
    !panelOverlay.classList.contains("hidden") &&
    panelTitle.textContent.includes("History")
  ) {
    // The panel drew this reply: retire a "panel" request, never an older
    // "auto" one that is still waiting for its own reply (#765).
    tabHistory.retireTailRequest(tab, "panel");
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
// Graph & DAG Visualizer moved to graphVisualizer.js (#770).
moduleGuard.loadModule("graphVisualizer.js", window.KervanGraphVisualizer, {
  $,
  KV,
  esc,
  escapeRegExp,
  panelRpc,
  renderTabBar,
  sanitizeDiagramSvg,
  tabBarExtras,
  // Graph code compares this to `tab.cwd`: the cwd string, not the tab object.
  getActiveTab: () => activeTab,
  getHandleTabMessage: () => handleTabMessage,
  setHandleTabMessage: (fn) => {
    handleTabMessage = fn;
  },
});

inputEl.focus();

// ═══════════════════════════════════════════════════════════════
// 9. Mailbox Email-Client Panel (read-only oversight, issue #136)
// ══════════════════════════════════════════════���════════════════
// Mailbox oversight panel moved to mailboxPanel.js (#770).
moduleGuard.loadModule("mailboxPanel.js", window.KervanMailboxPanel, {
  $,
  esc,
  getActiveWs,
  getActiveTab: () => activeTab,
  getHandleTabMessage: () => handleTabMessage,
  setHandleTabMessage: (fn) => {
    handleTabMessage = fn;
  },
});
moduleGuard.loadModule("livePanel.js", window.KervanLivePanel, {
  $,
  esc,
  openPanel,
  panelOverlay,
  panelBody,
  panelRpc,
  getActiveTab: () => activeTab,
  getHandleTabMessage: () => handleTabMessage,
  setHandleTabMessage: (fn) => {
    handleTabMessage = fn;
  },
});
