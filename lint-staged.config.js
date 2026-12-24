// Pre-commit gate. SECURITY (#473): commands are built WITHOUT interpolating
// staged filenames into shell strings. lint-staged appends (and escapes) the
// staged files itself when a command is a plain string, so a crafted
// filename on a malicious branch cannot execute shell metacharacters on the
// committer's machine at commit time.
//
// Per-package typecheck needs the package list, so those commands are
// returned as fixed strings with no filenames in them at all.
//
// `packages` and `typecheckCommands` are exported so their routing is pinned by
// scripts/lint-staged-config.test.mjs (#1356). A package missing from this list
// sends every one of its files down the whole-tree `npm run typecheck` branch —
// 16 s instead of 4.7 s on 8 cores, and silent.
export const packages = [
  "gateways/web",
  "gateways/feishu",
  "gateways/whatsapp",
  "gateways/telegram",
  "ts-ipc",
  "ui",
];

/** Returns the fixed typecheck commands for the affected packages (no filenames). */
export function typecheckCommands(filenames) {
  const affected = new Set();
  for (const f of filenames) {
    for (const pkg of packages) {
      if (f.startsWith(pkg + "/")) affected.add(pkg);
    }
  }
  const cmds = [...affected].map((pkg) => `npm run typecheck -w ${pkg}`);
  // Root-level TS files, or no workspace match, typecheck the whole tree.
  const hasRootTs = filenames.some((f) => {
    const parts = f.split("/");
    return parts.length <= 1 || !packages.includes(parts[0]);
  });
  if (hasRootTs || affected.size === 0) cmds.push("npm run typecheck");
  return cmds;
}

export default {
  "*.{js,jsx,mjs,cjs}": ["prettier --write", "eslint --fix"],
  "*.{json,md,yml,yaml}": ["prettier --write"],
  // Prettier has no shell parser; shellcheck is the gate for .sh (#577).
  // A plain string command receives the staged paths from lint-staged's
  // argv builder, so a crafted filename cannot inject shell metacharacters.
  "*.sh": "shellcheck",
  // .ps1 is deliberately not formatted: Prettier has no PowerShell parser and
  // no PowerShell linter is installed here, so running it through a wrong
  // parser would corrupt the script. It stays outside the format gate (#577).
  // Static strings receive staged paths safely via lint-staged's argv builder;
  // functions return whole-package/whole-crate commands with no filenames.
  "*.{ts,tsx}": [
    "prettier --write",
    "eslint --fix",
    (filenames) => typecheckCommands(filenames),
  ],
  "*.rs": [
    "rustfmt --edition 2021",
    () => [
      // `-D warnings` so this gate and `npm run lint` judge the crate by the
      // same rule. Without it a commit carrying a clippy warning passed the
      // hook and then failed `verify-all`, which teaches people to trust
      // neither.
      //
      // clippy above is already a type-check pass with these exact flags, so
      // the duplicate `check` invocation that used to follow it only repeated
      // the work (+29 s warm, measured). The `check` gate itself is unchanged
      // in `npm run check`, `verify-all` and CI (#1356).
      "cargo clippy --workspace --all-targets --all-features --locked -- -D warnings",
    ],
  ],
};
