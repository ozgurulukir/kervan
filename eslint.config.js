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
    ignores: ["node_modules/", ".husky/", "target/", "dist/"],
  },
  // JS-family tooling scripts are linted too when lint-staged passes them
  // explicitly (#577); no extra rules are imposed on them yet.
  {
    files: ["**/*.js", "**/*.mjs", "**/*.cjs"],
    languageOptions: { ecmaVersion: "latest", sourceType: "module" },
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
