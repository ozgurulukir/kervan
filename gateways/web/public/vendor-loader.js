// On-demand loading for the two heavy vendored bundles.
//
// mermaid (3.34 MB) renders only fenced ```mermaid blocks, and html2pdf
// (0.91 MB) only backs the "download PDF" button — together 4.24 MB of a
// 4.66 MB first load, downloaded eagerly for features most sessions never
// touch. They are now fetched on first use.
//
// The mermaid branch keeps the security invariant the eager `app.js` block used
// to carry: `securityLevel: "strict"` re-enables mermaid's internal sanitizer
// and disables HTML labels / clickable constructs in model-produced diagrams
// (#468). Never relax it to "loose", here or in themes.js.
(function () {
  "use strict";

  const SRC = {
    mermaid: "vendor/mermaid.min.js",
    html2pdf: "vendor/html2pdf.bundle.min.js",
  };
  const GLOBAL = { mermaid: "mermaid", html2pdf: "html2pdf" };
  const pending = new Map();

  function alreadyPresent(name) {
    const g = GLOBAL[name];
    return g ? typeof window[g] !== "undefined" : false;
  }

  function load(name) {
    const src = SRC[name];
    if (!src)
      return Promise.reject(new Error("unknown vendor bundle: " + name));
    if (alreadyPresent(name)) return Promise.resolve();
    const inFlight = pending.get(name);
    if (inFlight) return inFlight;

    const promise = new Promise((resolve, reject) => {
      const el = document.createElement("script");
      el.src = src;
      el.async = true;
      el.onload = () => {
        afterLoad(name);
        resolve();
      };
      el.onerror = () => {
        // Drop the entry so a retry (a second diagram, a second click) gets a
        // fresh attempt instead of the cached rejection.
        pending.delete(name);
        reject(new Error("failed to load " + src));
      };
      document.head.appendChild(el);
    });
    pending.set(name, promise);
    return promise;
  }

  function afterLoad(name) {
    if (name === "mermaid") initMermaid();
  }

  function initMermaid() {
    // themes.js picked the theme while mermaid was still absent, so it bailed
    // out of its own initialize(). Re-apply now: that path sets securityLevel
    // "strict" and the theme for the operator's current selection.
    const themes = window.KervanThemes;
    if (themes && typeof themes.apply === "function") {
      themes.apply(themes.load());
      return;
    }
    // themes.js failed to load: same guarded init app.js used to run inline.
    try {
      window.mermaid.initialize({
        startOnLoad: false,
        theme: "default",
        securityLevel: "strict",
      });
    } catch {
      /* a broken bundle must not take the page down */
    }
  }

  window.KervanVendor = { load };
})();
