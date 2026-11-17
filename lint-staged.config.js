// Pre-commit gate. SECURITY (#473): commands are built WITHOUT interpolating
// staged filenames into shell strings. lint-staged appends (and escapes) the
// staged files itself when a command is a plain string, so a crafted
// filename on a malicious branch cannot execute shell metacharacters on the
// committer's machine at commit time.
//
// Per-package typecheck needs the package list, so those commands are
// returned as fixed strings with no filenames in them at all.
const packages = [
  "gateways/web",
  "gateways/feishu",
  "gateways/whatsapp",
  "gateways/telegram",
  "ts-ipc",
];

/** Returns the fixed typecheck commands for the affected packages (no filenames). */
function typecheckCommands(filenames) {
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
  "*.{js,jsx}": ["prettier --write", "eslint --fix"],
  "*.{json,md,yml,yaml}": ["prettier --write"],
  "*.{ts,tsx}": (filenames) => [
    "prettier --write",
    "eslint --fix",
    ...typecheckCommands(filenames),
  ],
  // rustfmt is appended the staged paths by lint-staged (escaped); clippy and
  // check are whole-crate gates and take no filenames.
  "*.rs": (filenames) => [
    "rustfmt --edition 2021",
    "cargo clippy --manifest-path kervan-core/Cargo.toml --all-targets --all-features",
    "cargo check --manifest-path kervan-core/Cargo.toml --all-targets --all-features",
  ],
};
