import tsParser from "@typescript-eslint/parser";
import tsPlugin from "@typescript-eslint/eslint-plugin";

// The gate used to declare zero rules (#473) — it could never fail, no matter
// what the code contained. This enables @typescript-eslint/recommended as the
// baseline with one documented exception:
//
//   no-explicit-any is OFF: the IPC surface deliberately uses `any` at
//   protocol boundaries (see ts-ipc/protocol.ts). Enabling it now fails the
//   tree in 613 places; that migration is a follow-up ratchet, tracked in
//   the same issue, not a silent carve-out. Everything else in the preset is
//   enforced — a violation fails `npm run lint` and the CI lint step.
const rules = { ...tsPlugin.configs.recommended.rules };
delete rules["@typescript-eslint/no-explicit-any"];
// Required-signature parameters that a handler deliberately ignores are
// marked with a leading underscore; a prefixed name is an explicit
// "intentionally unused", not an accidental one.
rules["@typescript-eslint/no-unused-vars"] = [
  "error",
  { argsIgnorePattern: "^_", varsIgnorePattern: "^_", caughtErrors: "none" },
];

// Hand-written browser code is a classic script, not a module: it talks to the
// page through globals, and `new Function(src)` in `scripts/check-static-js.mjs`
// only PARSES it. A parse pass cannot see a scope violation, so `#734` shipped a
// `const` declared inside an `if` and read after it — a `ReferenceError` on every
// reconnect that both the syntax check and a suite of source-text assertions
// called green. `no-undef` is the rule that names it, and it costs one file list.
const browserGlobals = {
  window: "readonly",
  document: "readonly",
  location: "readonly",
  history: "readonly",
  navigator: "readonly",
  screen: "readonly",
  self: "readonly",
  globalThis: "readonly",
  localStorage: "readonly",
  console: "readonly",
  WebSocket: "readonly",
  fetch: "readonly",
  Headers: "readonly",
  Request: "readonly",
  Response: "readonly",
  AbortController: "readonly",
  URL: "readonly",
  URLSearchParams: "readonly",
  FormData: "readonly",
  Blob: "readonly",
  File: "readonly",
  FileList: "readonly",
  FileReader: "readonly",
  Image: "readonly",
  Audio: "readonly",
  Notification: "readonly",
  Option: "readonly",
  Event: "readonly",
  CustomEvent: "readonly",
  KeyboardEvent: "readonly",
  MouseEvent: "readonly",
  DragEvent: "readonly",
  Error: "readonly",
  DOMParser: "readonly",
  XMLSerializer: "readonly",
  HTMLElement: "readonly",
  Node: "readonly",
  NodeFilter: "readonly",
  MutationObserver: "readonly",
  IntersectionObserver: "readonly",
  ResizeObserver: "readonly",
  CSS: "readonly",
  TextDecoder: "readonly",
  TextEncoder: "readonly",
  Intl: "readonly",
  Range: "readonly",
  Selection: "readonly",
  getComputedStyle: "readonly",
  getSelection: "readonly",
  matchMedia: "readonly",
  performance: "readonly",
  crypto: "readonly",
  structuredClone: "readonly",
  queueMicrotask: "readonly",
  atob: "readonly",
  btoa: "readonly",
  alert: "readonly",
  prompt: "readonly",
  confirm: "readonly",
  setTimeout: "readonly",
  clearTimeout: "readonly",
  setInterval: "readonly",
  clearInterval: "readonly",
  requestAnimationFrame: "readonly",
  cancelAnimationFrame: "readonly",
  requestIdleCallback: "readonly",
  cancelIdleCallback: "readonly",
  scrollTo: "readonly",
  // Vendored bundles loaded as globals by index.html.
  marked: "readonly",
  hljs: "readonly",
  DOMPurify: "readonly",
  mermaid: "readonly",
  html2pdf: "readonly",
};

export default [
  {
    // `public/vendor/` is third-party and minified (mermaid alone is 3.3 MB): a
    // directory-wide lint parses it and dies on the default node heap. A block-scoped
    // `ignores` does NOT exempt a file from parsing — it only filters that block — so
    // the exclusion has to be here, where it means "not our code".
    ignores: [
      "node_modules/",
      ".husky/",
      "target/",
      "dist/",
      "gateways/web/public/vendor/",
    ],
  },
  // JS-family tooling scripts: the only rules that apply are the ones declared
  // below for `scripts/**` — this block just fixes the parse options.
  {
    files: ["**/*.js", "**/*.mjs", "**/*.cjs"],
    languageOptions: { ecmaVersion: "latest", sourceType: "module" },
  },
  // Tooling scripts had no rules at all, so an unused import or a local linted
  // green — exactly the "gate that cannot fail" shape (#473). `no-unused-vars`
  // needs no globals list and the tree is clean under it, so it is the cheap
  // ratchet. It cannot see an unused *export* (`eslint` exempts exported
  // bindings); that stays review-only. `no-undef` needs a node globals list and
  // is a follow-up.
  {
    files: ["scripts/**/*.mjs"],
    rules: {
      "no-unused-vars": [
        "error",
        {
          argsIgnorePattern: "^_",
          varsIgnorePattern: "^_",
          caughtErrors: "none",
        },
      ],
    },
  },
  // The hand-written client bundle: classic scripts served as-is, so `no-undef`
  // is the only thing standing between a typo'd or mis-scoped identifier and a
  // `ReferenceError` in the browser. `vendor/` is excluded — third-party bundles
  // are not ours to lint, and the largest is 3.3 MB.
  {
    files: ["gateways/web/public/**/*.js"],
    ignores: ["gateways/web/public/vendor/**"],
    languageOptions: {
      // LAST block wins for `sourceType` in flat-config order, which is why this
      // block sits after the generic `**/*.js` one: those files are classic scripts,
      // and linting them as modules would accept an `import` that the browser
      // rejects (adversarial review of #734).
      ecmaVersion: "latest",
      sourceType: "script",
      globals: browserGlobals,
    },
    rules: { "no-undef": "error" },
  },
  {
    files: ["**/*.ts", "**/*.tsx"],
    languageOptions: {
      parser: tsParser,
      parserOptions: {
        ecmaVersion: "latest",
        sourceType: "module",
        ecmaFeatures: { jsx: true },
      },
    },
    plugins: {
      "@typescript-eslint": tsPlugin,
    },
    rules,
  },
];
