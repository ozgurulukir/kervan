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

export default [
  {
    // `ui/public/vendor/` is third-party and minified (mermaid alone is 3.3 MB): a
    // directory-wide lint parses it and dies on the default node heap. A block-scoped
    // `ignores` does NOT exempt a file from parsing — it only filters that block — so
    // the exclusion has to be here, where it means "not our code".
    ignores: [
      "node_modules/",
      ".husky/",
      "target/",
      "kervan-core/target/",
      "dist/",
      "ui/public/vendor/",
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
